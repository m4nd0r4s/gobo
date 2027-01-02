//! G3+U1: the `ui` host module, headless, over real `.ui.ron` and `.style.ron` files.
#![allow(deprecated)]
use bevy::prelude::*;
use bevy::ui::Interaction;
use bevy_gobo::*;
use bevy_gobo_ui::*;
use gobo_core::schema::Value;
use prism_scene::sdm::Role;
use prism_scene::spawn::SceneEntityId;
use prism_scene::ui::{Builder, WidgetKind};
use prism_scene::ui_components::UiWidget;
use std::path::{Path, PathBuf};
use std::time::Duration;

const HUD_GOBO: &str = r#"
use ui
use ui::{@node, Clicked, Changed}
use ecs::{@behaviour, @on, @resource, @system, res, Entity}

@resource struct Cmd { op: int = 0 }
@resource struct Seen { clicks: int = 0, changes: int = 0, far_clicks: int = 0, far_changes: int = 0 }

@behaviour
struct Hud {
    var score: int = 0
    var bumps: int = 0
    var @node("play") play: Entity
    var @node("title") title: Entity
}

impl Hud {
    fn start(var self) { self.bumps += 1 }
    @on(event) fn clicked(var self, e: Clicked) {
        var s = res<mut Seen>()
        if e.node == self.play { s.clicks += 1 }
    }
    @on(event) fn changed(var self, e: Changed) {
        var s = res<mut Seen>()
        s.changes += 1
    }
}

/// A behaviour on an entity of its own: it fills a slot of the document and hears the clicks of what it built.
@behaviour
struct Far { var armed: bool = true }

impl Far {
    @on(update) fn frame(var self, dt: float) {
        let slot = ui::find("slot")
        if self.armed and slot.is_alive() {
            let _e = ui::fill(slot, ui::column("id: far", [ui::button("Far", "id: far_button"), ui::toggle("Far", "id: far_toggle")]))
        }
    }
    @on(event) fn clicked(var self, e: Clicked) {
        var s = res<mut Seen>()
        if e.node == ui::find("far_button") { s.far_clicks += 1 }
    }
    @on(event) fn changed(var self, e: Changed) {
        var s = res<mut Seen>()
        if e.node == ui::find("far_toggle") { s.far_changes += 1 }
    }
}

@system(Update)
fn run() {
    var c = res<mut Cmd>()
    let op = c.op
    c.op = 0
    if op == 1 {
        let e = ui::spawn("ui/hud.ui.ron")
    }
    if op == 2 {
        let e = ui::spawn_node(ui::column("id: root; gap: 8", [
            ui::text("Score: \{score}", "id: score"),
            ui::button("Pause", "id: pause; on_click: pause"),
        ]))
    }
    if op == 6 {
        ui::click(ui::find("far_button"))
    }
    if op == 4 {
        let root = ui::find("root")
        if root.is_alive() { ui::despawn(root) }
    }
    if op == 3 {
        let slot = ui::find("slot")
        if slot.is_alive() {
            let e = ui::fill(slot, ui::text("hi", "id: extra"))
        }
    }
}
"#;

const HUD_UI: &str = r##"(
    version: 1,
    role: Level,
    name: "hud",
    entities: [
        ( id: "root", name: "Hud", components: { "hud::Hud": () } ),
        ( id: "title", name: "Title", parent: "root", components: {
            "UiWidget": ( kind: Text ),
            "Text": ( "Score: {score:000}" ),
        } ),
        ( id: "play", name: "Play", parent: "root", components: {
            "UiWidget": ( kind: Button, class: "primary", on_click: "start" ),
            "Node": ( width: Px(100.0), height: Px(30.0) ),
        } ),
        ( id: "slot", name: "Slot", parent: "root", components: {
            "UiWidget": ( kind: Panel ),
        } ),
    ],
)"##;

const SHEET: &str = r##"(tokens: {"accent": "#ff0000"},
    classes: {"primary": (background: "$accent", border_color: "#000000",
        hover: (border_color: "#00ff00"), pressed: (border_color: "#0000ff"))})"##;

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn fixture(name: &str, ui: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("gobo-ui-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    write(&d, "scripts/hud.gobo", HUD_GOBO);
    write(&d, "assets/ui/hud.ui.ron", ui);
    write(&d, "assets/ui/theme.style.ron", SHEET);
    d
}

#[derive(Resource, Default)]
struct TextWrites(usize);

fn count_text_writes(q: Query<(), Changed<Text>>, mut n: ResMut<TextWrites>) {
    n.0 += q.iter().count();
}

fn app_in(d: &Path) -> App {
    let mut app = App::new();
    app.add_plugins(bevy::time::TimePlugin);
    app.register_type::<Transform>();
    app.add_plugins(GoboPlugin);
    app.add_plugins(GoboUiPlugin::new(d.join("assets")).style("ui/theme.style.ron"));
    app.world_mut().resource_mut::<GoboRuntime>().dt_override = Some(1.0 / 60.0);
    let r = app.world_mut().gobo_load_dir(&d.join("scripts"));
    assert!(r.rejected.is_none(), "{}", r.rejected.unwrap_or_default());
    app.init_resource::<TextWrites>();
    app.add_systems(PostUpdate, count_text_writes);
    app.update();
    app
}

fn resource_named(app: &App, suffix: &str) -> String {
    app.world()
        .resource::<GoboRuntime>()
        .resource_names()
        .into_iter()
        .find(|n| n.ends_with(suffix))
        .expect(suffix)
}

fn cmd(app: &mut App, op: i64) {
    let name = resource_named(app, "Cmd");
    app.world_mut()
        .resource_mut::<GoboRuntime>()
        .set_resource(&name, &format!("(op: {op})"))
        .unwrap();
    app.update();
    app.update();
}

fn seen(app: &App, field: &str) -> i64 {
    let name = resource_named(app, "Seen");
    match app
        .world()
        .resource::<GoboRuntime>()
        .resource_value(&name)
        .unwrap()
        .field(field)
    {
        Some(Value::Int(i)) => *i,
        other => panic!("{field}: {other:?}"),
    }
}

fn the_root(app: &App) -> Entity {
    app.world().resource::<GoboUi>().roots()[0]
}

fn widget(app: &App, id: &str) -> Entity {
    let ui = app.world().resource::<GoboUi>();
    ui.node(the_root(app), id)
        .unwrap_or_else(|| panic!("no widget {id}"))
}

/// A tree as plain data: id, name, text, kind, direction, gap.
fn dump(world: &World, root: Entity) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(e) = stack.pop() {
        let id = world.get::<SceneEntityId>(e).map(|i| i.0.clone());
        let name = world.get::<Name>(e).map(|n| n.to_string());
        let text = world.get::<Text>(e).map(|t| t.0.clone());
        let kind = world.get::<UiWidget>(e).map(|w| format!("{:?}", w.kind));
        let node = world
            .get::<Node>(e)
            .map(|n| format!("{:?} {:?}", n.flex_direction, n.row_gap));
        out.push(format!("{id:?} {name:?} {text:?} {kind:?} {node:?}"));
        if let Some(k) = world.get::<Children>(e) {
            let mut kids: Vec<Entity> = k.iter().collect();
            kids.reverse();
            stack.extend(kids);
        }
    }
    out
}

#[test]
fn a_document_and_a_built_tree_make_the_same_entities() {
    let d = fixture("same", HUD_UI);
    // the file is what the builder's scene writes
    let mut b = Builder::new();
    let t = b
        .add(WidgetKind::Text, "Score: {score}", "id: score", &[])
        .unwrap();
    let p = b
        .add(
            WidgetKind::Button,
            "Pause",
            "id: pause; on_click: pause",
            &[],
        )
        .unwrap();
    let c = b
        .add(
            WidgetKind::Panel,
            "",
            "direction: column; id: root; gap: 8",
            &[t, p],
        )
        .unwrap();
    let scene = b.scene(c, "ui");
    assert_eq!(scene.role, Role::Level);
    let mut text = String::from("(version: 1, role: Level, name: \"ui\", entities: [\n");
    for e in &scene.entities {
        text.push_str(prism_scene::format::entity_text(e, 4).trim_end());
        text.push_str(",\n");
    }
    text.push_str("])");
    write(&d, "assets/ui/same.ui.ron", &text);
    let mut app = app_in(&d);
    let from_file = spawn_document(app.world_mut(), "ui/same.ui.ron").unwrap();
    cmd(&mut app, 2);
    let built = app
        .world()
        .resource::<GoboUi>()
        .roots()
        .into_iter()
        .find(|r| *r != from_file)
        .expect("the built tree is up");
    let a = dump(app.world(), from_file);
    let b = dump(app.world(), built);
    assert_eq!(a, b);
    assert_eq!(a.len(), 4, "{a:#?}");
    // it is screen-space UI: a root with no parent
    assert!(app.world().get::<ChildOf>(built).is_none());
}

#[test]
fn the_controller_is_attached_to_the_root_and_its_nodes_are_filled() {
    let d = fixture("ctl", HUD_UI);
    let mut app = app_in(&d);
    cmd(&mut app, 1);
    let root = the_root(&app);
    let v = app
        .world()
        .behaviour_value(root, "hud::Hud")
        .expect("the controller is on the root");
    let play = widget(&app, "play");
    let title = widget(&app, "title");
    assert_eq!(v.field("play"), Some(&Value::Int(play.to_bits() as i64)));
    assert_eq!(v.field("title"), Some(&Value::Int(title.to_bits() as i64)));
    // the style class gave the button its colour
    let bg = app.world().get::<BackgroundColor>(play).expect("styled").0;
    assert_eq!(bg.to_srgba().red, 1.0);
}

#[test]
fn a_progress_written_without_its_value_still_takes_one() {
    // a hand-written document names only the widget kind: set_value must still have a UiProgress to set
    let ui = HUD_UI.replace(
        r#"( id: "slot", name: "Slot", parent: "root", components: {
            "UiWidget": ( kind: Panel ),
        } ),"#,
        r#"( id: "slot", name: "Slot", parent: "root", components: {
            "UiWidget": ( kind: Panel ),
        } ),
        ( id: "bar", name: "Bar", parent: "root", components: {
            "UiWidget": ( kind: Progress ),
        } ),"#,
    );
    assert!(ui.contains("\"bar\""));
    let d = fixture("progress", &ui);
    let mut app = app_in(&d);
    cmd(&mut app, 1);
    let bar = widget(&app, "bar");
    assert!(
        app.world()
            .get::<prism_scene::ui_components::UiProgress>(bar)
            .is_some(),
        "a Progress widget has its UiProgress"
    );
}

#[test]
fn despawning_a_document_takes_its_controller_with_it() {
    // the controller's instance must go with the document, not keep running (it once did: the entity was despawned while
    // the runtime was out of the world, so the instance was never dropped)
    let d = fixture("despawn", HUD_UI);
    let mut app = app_in(&d);
    cmd(&mut app, 1);
    assert_eq!(
        app.world()
            .resource::<GoboRuntime>()
            .instance_count("hud::Hud"),
        1
    );
    cmd(&mut app, 4);
    app.update();
    assert!(app.world().resource::<GoboUi>().roots().is_empty());
    assert_eq!(
        app.world()
            .resource::<GoboRuntime>()
            .instance_count("hud::Hud"),
        0,
        "the controller of a despawned document is gone"
    );
}

#[test]
fn a_method_a_widget_names_that_the_controller_lacks_is_reported() {
    let d = fixture(
        "methods",
        &HUD_UI.replace("on_click: \"start\"", "on_click: \"starx\""),
    );
    let mut app = app_in(&d);
    cmd(&mut app, 1);
    let problems = check_methods(app.world());
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("`play`") && problems[0].contains("starx"));
    let d = fixture("methods_ok", HUD_UI);
    let mut app = app_in(&d);
    cmd(&mut app, 1);
    assert!(check_methods(app.world()).is_empty());
}

#[test]
fn a_style_hover_and_pressed_set_the_border_colour() {
    let d = fixture("border", HUD_UI);
    let mut app = app_in(&d);
    cmd(&mut app, 1);
    let play = widget(&app, "play");
    let border = |app: &mut App, i: Interaction| {
        *app.world_mut().get_mut::<Interaction>(play).unwrap() = i;
        app.update();
        app.world().get::<BorderColor>(play).unwrap().top.to_srgba()
    };
    let g = border(&mut app, Interaction::Hovered);
    assert!(g.green > 0.99 && g.red < 0.01, "{g:?}");
    let b = border(&mut app, Interaction::Pressed);
    assert!(b.blue > 0.99 && b.green < 0.01, "{b:?}");
    let base = border(&mut app, Interaction::None);
    assert!(
        base.red < 0.01 && base.green < 0.01 && base.blue < 0.01,
        "{base:?}"
    );
}

#[test]
fn a_finger_that_goes_up_on_a_button_clicks_it() {
    use bevy::input::touch::{TouchInput, TouchPhase, Touches, touch_screen_input_system};
    let d = fixture("finger", HUD_UI);
    let mut app = app_in(&d);
    app.init_resource::<Touches>()
        .add_message::<TouchInput>()
        .add_systems(PreUpdate, touch_screen_input_system);
    cmd(&mut app, 1);
    let play = widget(&app, "play");
    let mut tap = |x: f32| {
        // (no layout here: the button is 100 pixels wide and has its middle at 50, 50)
        app.world_mut().entity_mut(play).insert((
            bevy::ui::ComputedNode {
                size: Vec2::splat(100.0),
                ..bevy::ui::ComputedNode::DEFAULT
            },
            bevy::ui::UiGlobalTransform::from_xy(50.0, 50.0),
        ));
        // Bevy's own answer when the finger is gone is `None`: there is no pointer any more
        for (phase, state) in [
            (TouchPhase::Started, Interaction::Pressed),
            (TouchPhase::Ended, Interaction::None),
        ] {
            app.world_mut().write_message(TouchInput {
                phase,
                position: Vec2::new(x, 50.0),
                window: Entity::PLACEHOLDER,
                force: None,
                id: 1,
            });
            *app.world_mut().get_mut::<Interaction>(play).unwrap() = state;
            app.update();
        }
        app.update();
        seen(&app, "clicks")
    };
    assert_eq!(tap(40.0), 1);
    assert_eq!(tap(400.0), 1, "the finger slid off the button");
}

#[test]
fn a_click_calls_the_method_and_sends_the_event() {
    let d = fixture("click", HUD_UI);
    let mut app = app_in(&d);
    cmd(&mut app, 1);
    let play = widget(&app, "play");
    let press = |app: &mut App, i: Interaction| {
        *app.world_mut().get_mut::<Interaction>(play).unwrap() = i;
        app.update();
    };
    press(&mut app, Interaction::Hovered);
    press(&mut app, Interaction::Pressed);
    assert_eq!(seen(&app, "clicks"), 0, "a press is not a click");
    press(&mut app, Interaction::Hovered);
    app.update();
    let v = app
        .world()
        .behaviour_value(the_root(&app), "hud::Hud")
        .unwrap();
    assert_eq!(
        v.field("bumps"),
        Some(&Value::Int(1)),
        "on_click: start ran"
    );
    assert_eq!(seen(&app, "clicks"), 1, "the Clicked event arrived");
    // released away from the button: no click
    press(&mut app, Interaction::Pressed);
    press(&mut app, Interaction::None);
    app.update();
    assert_eq!(seen(&app, "clicks"), 1);
}

#[derive(Resource, Default)]
struct Used(Vec<(String, f32)>);

fn log_used(mut messages: MessageReader<bevy_gobo_ui::UiUsed>, mut used: ResMut<Used>) {
    for m in messages.read() {
        used.0.push((m.method.clone(), m.value));
    }
}

#[test]
fn using_a_widget_sends_what_was_used_for_the_game_to_make_a_sound() {
    let d = fixture("used", HUD_UI);
    let mut app = app_in(&d);
    app.init_resource::<Used>().add_systems(Update, log_used);
    cmd(&mut app, 1);
    let play = widget(&app, "play");
    for i in [
        Interaction::Hovered,
        Interaction::Pressed,
        Interaction::Hovered,
    ] {
        *app.world_mut().get_mut::<Interaction>(play).unwrap() = i;
        app.update();
    }
    app.update();
    let used = &app.world().resource::<Used>().0;
    assert_eq!(
        used,
        &[("start".to_string(), 0.0)],
        "a click says its method, once"
    );
}

#[test]
fn moving_a_slider_sends_its_new_value_to_the_game() {
    let ui = HUD_UI.replace(
        "( id: \"slot\"",
        "( id: \"volume\", name: \"Volume\", parent: \"root\", components: { \"UiWidget\": ( kind: Slider, on_change: \"start\" ), \"UiSlider\": ( min: 0.0, max: 1.0, value: 1.0, step: 0.05 ) } ),\n        ( id: \"slot\"",
    );
    let d = fixture("slider", &ui);
    let mut app = app_in(&d);
    app.init_resource::<Used>().add_systems(Update, log_used);
    cmd(&mut app, 1);
    let volume = widget(&app, "volume");
    *app.world_mut().get_mut::<Interaction>(volume).unwrap() = Interaction::Pressed;
    app.world_mut()
        .get_mut::<bevy::ui::RelativeCursorPosition>(volume)
        .unwrap()
        .normalized = Some(Vec2::new(-0.25, 0.0));
    app.update();
    app.update();
    let used = &app.world().resource::<Used>().0;
    assert_eq!(used.len(), 1, "{used:?}");
    assert_eq!(used[0].0, "start");
    assert!(
        (used[0].1 - 0.25).abs() < 0.001,
        "a quarter of the way: {}",
        used[0].1
    );
    // the same place again is no change, and so says nothing
    app.update();
    assert_eq!(app.world().resource::<Used>().0.len(), 1);
}

#[test]
fn bindings_rewrite_the_text_only_when_a_value_changed() {
    let d = fixture("bind", HUD_UI);
    // headless: no TextPlugin, so the font types are registered by hand (a game has them)
    let mut app = app_in(&d);
    app.register_type::<TextFont>()
        .register_type::<bevy::text::FontSource>()
        .register_type::<Vec<bevy::text::FontSource>>()
        .register_type::<Handle<Font>>()
        .register_type_data::<Handle<Font>, ReflectDefault>();
    cmd(&mut app, 1);
    let title = widget(&app, "title");
    let text = |app: &App| app.world().get::<Text>(title).unwrap().0.clone();
    assert_eq!(text(&app), "Score: 000");
    let root = the_root(&app);
    app.world_mut()
        .set_behaviour_field(root, "hud::Hud", "score", Value::Int(7))
        .unwrap();
    app.update();
    assert_eq!(text(&app), "Score: 007");
    let before = app.world().resource::<TextWrites>().0;
    for _ in 0..10 {
        app.update();
    }
    assert_eq!(
        app.world().resource::<TextWrites>().0,
        before,
        "a frame without a change writes no text"
    );
}

#[test]
fn a_changed_file_reloads_the_ui_and_the_controller_keeps_its_state() {
    let d = fixture("reload", HUD_UI);
    let mut app = app_in(&d);
    cmd(&mut app, 1);
    let root = the_root(&app);
    let old_play = widget(&app, "play");
    app.world_mut()
        .set_behaviour_field(root, "hud::Hud", "bumps", Value::Int(5))
        .unwrap();
    let edited = HUD_UI.replace("Score:", "Points:");
    write(&d, "assets/ui/hud.ui.ron", &edited);
    app.world_mut()
        .resource_mut::<Time<Real>>()
        .advance_by(Duration::from_secs(2));
    app.update();
    app.update();
    assert_eq!(app.world().resource::<GoboUi>().reloads, 1);
    assert_eq!(
        the_root(&app),
        root,
        "the root, and so the controller, stays"
    );
    let v = app.world().behaviour_value(root, "hud::Hud").unwrap();
    assert_eq!(v.field("bumps"), Some(&Value::Int(5)));
    let new_play = widget(&app, "play");
    assert_ne!(new_play, old_play);
    assert_eq!(
        v.field("play"),
        Some(&Value::Int(new_play.to_bits() as i64))
    );
    let title = widget(&app, "title");
    assert_eq!(app.world().get::<Text>(title).unwrap().0, "Points: 000");
}

#[test]
fn a_changed_class_updates_every_widget_that_uses_it() {
    let d = fixture("style", HUD_UI);
    let mut app = app_in(&d);
    cmd(&mut app, 1);
    let colour = |app: &App| {
        app.world()
            .get::<BackgroundColor>(widget(app, "play"))
            .unwrap()
            .0
            .to_srgba()
    };
    assert_eq!(colour(&app).red, 1.0);
    write(
        &d,
        "assets/ui/theme.style.ron",
        r##"(tokens: {"accent": "#0000ff"}, classes: {"primary": (background: "$accent")})"##,
    );
    app.world_mut()
        .resource_mut::<Time<Real>>()
        .advance_by(Duration::from_secs(2));
    app.update();
    app.update();
    let c = colour(&app);
    assert_eq!((c.red, c.blue), (0.0, 1.0));
}

#[test]
fn the_widget_ids_are_a_typed_interface_and_a_missing_id_is_a_compile_error() {
    let d = fixture("iface", HUD_UI);
    let mut app = app_in(&d);
    let text = app.world().resource::<GoboRuntime>().interface();
    assert!(text.contains("enum hud__Hud__nodes"), "{text}");
    assert!(text.contains("play"), "{text}");
    // the same script with an id the document does not have
    let bad = HUD_GOBO.replace("@node(\"title\")", "@node(\"ttle\")");
    write(&d, "scripts/hud.gobo", &bad);
    let r = app.world_mut().gobo_load_dir(&d.join("scripts"));
    let why = r.rejected.expect("an unknown id is rejected");
    assert!(why.contains("E0273"), "{why}");
}

#[test]
fn a_script_fills_a_slot_of_an_authored_ui() {
    let d = fixture("slot", HUD_UI);
    let mut app = app_in(&d);
    cmd(&mut app, 1);
    let slot = widget(&app, "slot");
    assert!(app.world().get::<Children>(slot).is_none());
    cmd(&mut app, 3);
    let kids: Vec<Entity> = app
        .world()
        .get::<Children>(slot)
        .expect("the slot holds the new widget")
        .iter()
        .collect();
    assert_eq!(kids.len(), 1);
    assert_eq!(app.world().get::<Text>(kids[0]).unwrap().0, "hi");
}

#[test]
fn filling_a_slot_with_the_same_tree_keeps_its_widgets() {
    let d = fixture("slot-same", HUD_UI);
    let mut app = app_in(&d);
    cmd(&mut app, 1);
    let slot = widget(&app, "slot");
    cmd(&mut app, 3);
    let first: Vec<Entity> = app.world().get::<Children>(slot).unwrap().iter().collect();
    cmd(&mut app, 3);
    let again: Vec<Entity> = app.world().get::<Children>(slot).unwrap().iter().collect();
    assert_eq!(first, again, "the same tree must not be spawned again");
}

#[test]
fn the_readable_font_replaces_ui_text_but_never_the_worlds_own_writing() {
    let d = fixture("readable", HUD_UI);
    let mut app = app_in(&d);
    let font: Handle<Font> = Handle::default();
    let plain = app
        .world_mut()
        .spawn((Text::new("menu"), TextFont::from_font_size(18.0)))
        .id();
    let opted_out = app
        .world_mut()
        .spawn((
            Text::new("sign"),
            TextFont::from_font_size(18.0),
            UiWidget {
                readable_on_shift: false,
                ..default()
            },
        ))
        .id();
    let page = app.world_mut().spawn(Node::default()).insert(Diegetic).id();
    let written = app
        .world_mut()
        .spawn((
            Text::new("letter"),
            TextFont::from_font_size(18.0),
            ChildOf(page),
        ))
        .id();
    let flagged = app
        .world_mut()
        .spawn((
            Text::new("note"),
            TextFont::from_font_size(18.0),
            UiWidget {
                diegetic: true,
                ..default()
            },
        ))
        .id();
    {
        let mut r = app.world_mut().resource_mut::<Readable>();
        r.font = Some(font);
        r.always = true;
    }
    app.update();
    let size = |app: &App, e: Entity| app.world().get::<TextFont>(e).unwrap().font_size;
    let swapped = |app: &App, e: Entity| {
        app.world().get::<TextFont>(e).unwrap().font_smoothing == bevy::text::FontSmoothing::None
    };
    assert!(swapped(&app, plain), "UI text is swapped by default");
    assert_eq!(
        size(&app, plain),
        bevy::text::FontSize::Px(25.0),
        "and snapped to the pixel grid"
    );
    for e in [opted_out, written, flagged] {
        assert!(!swapped(&app, e), "{e:?} must keep its own font");
        assert_eq!(size(&app, e), bevy::text::FontSize::Px(18.0));
    }
    // turned off again, the swapped text goes back
    app.world_mut().resource_mut::<Readable>().always = false;
    app.update();
    assert!(!swapped(&app, plain));
    assert_eq!(size(&app, plain), bevy::text::FontSize::Px(18.0));
}

#[test]
fn a_style_font_list_is_a_fallback_chain_on_the_text() {
    let ui = HUD_UI.replace("( kind: Text )", "( kind: Text, class: \"pixel\" )");
    let d = fixture("fontlist", &ui);
    write(
        &d,
        "assets/ui/theme.style.ron",
        r##"(classes: {"pixel": (font: ["fonts/pixel.ttf", "fonts/latin1.ttf"]),
            "primary": (background: "#ff0000")})"##,
    );
    // headless: no TextPlugin, so the font types are registered by hand (a game has them)
    let mut app = app_in(&d);
    app.register_type::<TextFont>()
        .register_type::<bevy::text::FontSource>()
        .register_type::<Vec<bevy::text::FontSource>>()
        .register_type::<Handle<Font>>()
        .register_type_data::<Handle<Font>, ReflectDefault>();
    cmd(&mut app, 1);
    let title = widget(&app, "title");
    let font = app
        .world()
        .get::<TextFont>(title)
        .expect("the class gives the text a TextFont");
    match &font.font {
        bevy::text::FontSource::List(list) => assert_eq!(list.len(), 2, "{list:?}"),
        other => panic!("expected a fallback list, got {other:?}"),
    }
}

#[test]
fn a_behaviour_hears_the_clicks_of_the_widgets_it_filled_wherever_it_lives() {
    let d = fixture("far-owner", HUD_UI);
    let mut app = app_in(&d);
    cmd(&mut app, 1);
    let far = app.world_mut().spawn_empty().id();
    app.world_mut()
        .add_behaviour(far, "hud::Far", None)
        .unwrap();
    app.update();
    app.update();
    let button = find_under(app.world(), the_root(&app), "far_button")
        .expect("the far behaviour filled the slot");
    let press = |app: &mut App, i: Interaction| {
        *app.world_mut().get_mut::<Interaction>(button).unwrap() = i;
        app.update();
    };
    press(&mut app, Interaction::Hovered);
    press(&mut app, Interaction::Pressed);
    press(&mut app, Interaction::Hovered);
    app.update();
    assert_eq!(
        seen(&app, "far_clicks"),
        1,
        "the behaviour that built the button heard the click"
    );
    assert_eq!(
        seen(&app, "clicks"),
        0,
        "the controller's own button was not clicked"
    );
}

#[test]
fn ui_click_clicks_a_button_as_the_mouse_would() {
    let d = fixture("click-by-script", HUD_UI);
    let mut app = app_in(&d);
    cmd(&mut app, 1);
    let far = app.world_mut().spawn_empty().id();
    app.world_mut()
        .add_behaviour(far, "hud::Far", None)
        .unwrap();
    app.update();
    app.update();
    cmd(&mut app, 6);
    app.update();
    assert_eq!(
        seen(&app, "far_clicks"),
        1,
        "the script's click reached the behaviour that built the button"
    );
}

#[test]
fn the_font_token_of_the_sheet_is_the_font_of_text_that_names_none() {
    let d = fixture("font", HUD_UI);
    for (sheet, want) in [
        (r#"(tokens: {"font": "fonts/a.ttf"})"#, "a"),
        (r#"(tokens: {"font": ["fonts/a.ttf", "fonts/b.ttf"]})"#, "b"),
        ("()", "bevy"),
    ] {
        write(&d, "assets/ui/theme.style.ron", sheet);
        write(&d, "assets/fonts/a.ttf", "a");
        write(&d, "assets/fonts/b.ttf", "b");
        let mut app = App::new();
        let mut fonts = Assets::<Font>::default();
        let _ = fonts.insert(AssetId::default(), Font::from_bytes(b"bevy".to_vec()));
        app.insert_resource(fonts);
        app.add_plugins((bevy::time::TimePlugin, GoboPlugin));
        app.add_plugins(GoboUiPlugin::new(d.join("assets")).style("ui/theme.style.ron"));
        app.update();
        let fonts = app.world().resource::<Assets<Font>>();
        let font = fonts.get(AssetId::default()).unwrap();
        assert_eq!(font.data.as_ref(), want.as_bytes());
    }
}
