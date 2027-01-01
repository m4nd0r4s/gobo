//! Keyboard and gamepad focus and `ui::tween`, headless: the widgets have no layout, so they are placed with `UiRectOverride`.
#![allow(deprecated)]
use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use bevy_gobo::*;
use bevy_gobo_ui::*;
use gobo_core::schema::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

const MAP: &str = r#"(actions: [
    (name: "menu_up", kind: Button, bindings: [Key("W")]),
    (name: "menu_down", kind: Button, bindings: [Key("S")]),
    (name: "menu_left", kind: Button, bindings: [Key("A")]),
    (name: "menu_right", kind: Button, bindings: [Key("D")]),
    (name: "menu_confirm", kind: Button, bindings: [Key("Enter")]),
    (name: "menu_hold", kind: Button, bindings: [Key("X")]),
])"#;

const SCRIPT: &str = r#"
use ui
use ecs::{@behaviour, @resource, @system, res}

@resource struct Cmd { op: int = 0 }
@resource struct Seen { a: int = 0, b: int = 0, c: int = 0, volume: float = 0.0, flips: int = 0, choice: int = 0 }

@behaviour
struct Menu { var x: int = 0 }

impl Menu {
    fn pick_a(var self) { var s = res<mut Seen>(); s.a += 1 }
    fn pick_b(var self) { var s = res<mut Seen>(); s.b += 1 }
    fn pick_c(var self) { var s = res<mut Seen>(); s.c += 1 }
    fn volume_changed(var self) { var s = res<mut Seen>(); s.volume = ui::value_of(ui::find("volume")) }
    fn flipped(var self) { var s = res<mut Seen>(); s.flips += 1 }
    fn choose(var self) { var s = res<mut Seen>(); s.choice += ui::nav_step() }
}

@system(Update)
fn run() {
    var c = res<mut Cmd>()
    let op = c.op
    c.op = 0
    if op == 1 {
        let root = ui::spawn("ui/menu.ui.ron")
        ui::focus_scope(root)
    }
    if op == 2 { ui::set_hold(ui::find("c"), 0.5) }
    if op == 3 { ui::focus(ui::find("c")) }
    if op == 4 { ui::glide(ui::find("a"), "left", 0.0, 90.0, 0.3, 3) }
    if op == 5 { ui::set_calm(true) }
    if op == 6 { ui::set_enabled(ui::find("b"), false) }
}
"#;

const UI: &str = r##"(
    version: 1,
    role: Level,
    name: "menu",
    entities: [
        ( id: "root", name: "Menu", components: { "menu::Menu": () } ),
        ( id: "a", name: "A", parent: "root", components: { "UiWidget": ( kind: Button, on_click: "pick_a" ) } ),
        ( id: "b", name: "B", parent: "root", components: { "UiWidget": ( kind: Button, on_click: "pick_b" ) } ),
        ( id: "c", name: "C", parent: "root", components: { "UiWidget": ( kind: Button, on_click: "pick_c" ) } ),
        ( id: "volume", name: "Volume", parent: "root", components: { "UiWidget": ( kind: Slider, on_change: "volume_changed" ), "UiSlider": ( min: 0.0, max: 1.0, value: 0.5, step: 0.25 ) } ),
        ( id: "switch", name: "Switch", parent: "root", components: { "UiWidget": ( kind: Toggle, on_change: "flipped" ), "UiToggle": ( on: false ) } ),
        ( id: "choice", name: "Choice", parent: "root", components: { "UiWidget": ( kind: Button, on_change: "choose" ) } ),
    ],
)"##;

fn fixture(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("gobo-focus-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    for (rel, text) in [("scripts/menu.gobo", SCRIPT), ("assets/ui/menu.ui.ron", UI)] {
        let p = d.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    d
}

fn app_in(d: &Path) -> App {
    let mut app = App::new();
    app.add_plugins(bevy::time::TimePlugin);
    app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
        50,
    )));
    app.register_type::<Transform>();
    app.add_plugins(GoboPlugin);
    app.add_plugins(GoboInputPlugin::from_text(MAP));
    app.add_plugins(GoboUiPlugin::new(d.join("assets")));
    app.world_mut().resource_mut::<GoboRuntime>().dt_override = Some(1.0 / 60.0);
    let r = app.world_mut().gobo_load_dir(&d.join("scripts"));
    assert!(r.rejected.is_none(), "{}", r.rejected.unwrap_or_default());
    app.update();
    app
}

fn name_of(app: &App, suffix: &str) -> String {
    app.world()
        .resource::<GoboRuntime>()
        .resource_names()
        .into_iter()
        .find(|n| n.ends_with(suffix))
        .expect(suffix)
}

fn cmd(app: &mut App, op: i64) {
    let name = name_of(app, "Cmd");
    app.world_mut()
        .resource_mut::<GoboRuntime>()
        .set_resource(&name, &format!("(op: {op})"))
        .unwrap();
    app.update();
    app.update();
}

fn seen(app: &App, field: &str) -> Value {
    let name = name_of(app, "Seen");
    app.world()
        .resource::<GoboRuntime>()
        .resource_value(&name)
        .unwrap()
        .field(field)
        .cloned()
        .unwrap_or_else(|| panic!("{field}"))
}

fn int(app: &App, field: &str) -> i64 {
    match seen(app, field) {
        Value::Int(i) => i,
        other => panic!("{field}: {other:?}"),
    }
}

fn node(app: &App, id: &str) -> Entity {
    let ui = app.world().resource::<GoboUi>();
    ui.node(ui.roots()[0], id)
        .unwrap_or_else(|| panic!("no widget {id}"))
}

/// A column of widgets with no layout: each gets a place on the screen, 60 px apart.
fn lay_out(app: &mut App) {
    for (i, id) in ["a", "b", "c", "volume", "switch", "choice"]
        .iter()
        .enumerate()
    {
        let e = node(app, id);
        app.world_mut().entity_mut(e).insert((
            Node::default(),
            UiRectOverride {
                centre: Vec2::new(100.0, 40.0 + 60.0 * i as f32),
                size: Vec2::new(180.0, 40.0),
            },
        ));
    }
}

fn press(app: &mut App, action: &str) {
    app.world_mut()
        .resource_mut::<GoboInput>()
        .inject(action, Vec2::X);
    app.update();
    app.world_mut().resource_mut::<GoboInput>().release(action);
    app.update();
}

fn focused_is(app: &App, id: &str) -> bool {
    app.world().resource::<UiNav>().focused() == Some(node(app, id))
}

fn open(name: &str) -> App {
    let d = fixture(name);
    let mut app = app_in(&d);
    cmd(&mut app, 1);
    lay_out(&mut app);
    app.update();
    app
}

#[test]
fn the_focus_starts_on_the_first_widget_and_the_arrows_walk_the_column() {
    let mut app = open("walk");
    assert!(focused_is(&app, "a"), "the first widget, top to bottom");
    assert!(
        app.world().get::<UiFocused>(node(&app, "a")).is_some(),
        "the focused widget is marked"
    );
    press(&mut app, "menu_down");
    assert!(focused_is(&app, "b"));
    assert!(
        app.world().get::<UiFocused>(node(&app, "a")).is_none(),
        "only one is marked"
    );
    press(&mut app, "menu_down");
    assert!(focused_is(&app, "c"));
    press(&mut app, "menu_up");
    assert!(focused_is(&app, "b"));
    press(&mut app, "menu_left");
    assert!(focused_is(&app, "b"), "left in a column goes nowhere");
}

#[test]
fn confirm_clicks_the_focused_button_and_the_method_runs() {
    let mut app = open("confirm");
    press(&mut app, "menu_down");
    press(&mut app, "menu_confirm");
    assert_eq!((int(&app, "a"), int(&app, "b"), int(&app, "c")), (0, 1, 0));
    press(&mut app, "menu_up");
    press(&mut app, "menu_confirm");
    assert_eq!((int(&app, "a"), int(&app, "b")), (1, 1));
}

#[test]
fn a_disabled_widget_is_skipped() {
    let mut app = open("skip");
    cmd(&mut app, 6);
    press(&mut app, "menu_down");
    assert!(
        focused_is(&app, "c"),
        "b is disabled: the focus steps over it"
    );
}

#[test]
fn left_and_right_move_a_slider_flip_a_toggle_and_step_a_choice() {
    let mut app = open("sides");
    for _ in 0..3 {
        press(&mut app, "menu_down");
    }
    assert!(focused_is(&app, "volume"));
    press(&mut app, "menu_right");
    match seen(&app, "volume") {
        Value::Float(f) => assert!((f - 0.75).abs() < 1e-6, "a step of a quarter: {f}"),
        other => panic!("{other:?}"),
    }
    press(&mut app, "menu_left");
    press(&mut app, "menu_left");
    match seen(&app, "volume") {
        Value::Float(f) => assert!((f - 0.25).abs() < 1e-6, "{f}"),
        other => panic!("{other:?}"),
    }
    press(&mut app, "menu_down");
    assert!(focused_is(&app, "switch"));
    press(&mut app, "menu_right");
    press(&mut app, "menu_right");
    assert_eq!(
        int(&app, "flips"),
        1,
        "right sets it on once, again changes nothing"
    );
    press(&mut app, "menu_left");
    assert_eq!(int(&app, "flips"), 2, "left sets it off");
    press(&mut app, "menu_down");
    assert!(focused_is(&app, "choice"));
    press(&mut app, "menu_right");
    press(&mut app, "menu_right");
    press(&mut app, "menu_left");
    assert_eq!(
        int(&app, "choice"),
        1,
        "two steps up, one down: the method read ui::nav_step() each time"
    );
}

#[test]
fn holding_the_hold_action_confirms_a_widget_that_asks_for_a_hold() {
    let mut app = open("hold");
    cmd(&mut app, 2);
    cmd(&mut app, 3);
    app.update();
    assert!(focused_is(&app, "c"), "ui::focus picks a widget");
    press(&mut app, "menu_confirm");
    assert_eq!(
        int(&app, "c"),
        0,
        "a plain confirm does not click a hold widget"
    );
    app.world_mut()
        .resource_mut::<GoboInput>()
        .inject("menu_hold", Vec2::X);
    for _ in 0..4 {
        app.update();
    }
    assert_eq!(int(&app, "c"), 0, "0.2 s is not enough");
    for _ in 0..8 {
        app.update();
    }
    assert_eq!(int(&app, "c"), 1, "0.5 s held: clicked once");
    for _ in 0..8 {
        app.update();
    }
    assert_eq!(int(&app, "c"), 1, "and only once while it stays held");
    app.world_mut()
        .resource_mut::<GoboInput>()
        .release("menu_hold");
    app.update();
}

#[test]
fn the_pointer_moving_onto_a_widget_takes_the_focus() {
    let mut app = open("pointer");
    let c = node(&app, "c");
    *app.world_mut().get_mut::<Interaction>(c).unwrap() = Interaction::Hovered;
    app.update();
    assert!(focused_is(&app, "c"));
    // it stays hovered: the keys are not fought over
    press(&mut app, "menu_up");
    assert!(focused_is(&app, "b"));
}

#[test]
fn a_tween_moves_in_steps_and_calm_menus_jump() {
    let mut app = open("tween");
    cmd(&mut app, 4);
    let a = node(&app, "a");
    let left = |app: &App| app.world().get::<Node>(a).unwrap().left;
    app.update();
    let first = left(&app);
    assert!(
        matches!(first, Val::Px(v) if v > 0.0 && v < 90.0),
        "{first:?}"
    );
    for _ in 0..10 {
        app.update();
    }
    assert_eq!(left(&app), Val::Px(90.0));
    assert!(
        app.world().get::<UiTween>(a).is_none(),
        "an arrived tween goes away"
    );
    cmd(&mut app, 5);
    cmd(&mut app, 4);
    assert_eq!(left(&app), Val::Px(90.0));
}
