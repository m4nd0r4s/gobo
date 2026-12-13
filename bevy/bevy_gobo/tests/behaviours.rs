//! The proposal's behaviour examples, run headless in a Bevy app and asserted.
use bevy::prelude::*;
use bevy_gobo::State;
use bevy_gobo::*;
use gobo_core::schema::Value;

fn app() -> App {
    let mut app = App::new();
    app.add_plugins(GoboPlugin);
    app.world_mut().resource_mut::<GoboRuntime>().dt_override = Some(1.0 / 60.0);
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

const DOOR: &str = r#"use bevy::Transform
use math
use ecs::{@event, @behaviour, @on}
use ecs::Entity
use math::Quat
use editor::@range
@event struct Interacted { by: Entity }

/// A hinged door.
@behaviour(requires: [Transform])
struct Door {
    export @range(0, 180) open_angle: float = 90.0
    export locked: bool = false
    var openness: float = 0.0
    var target: float = 0.0
}

impl Door {
    @on(update) fn update(var self, dt: float) {
        self.openness = math::approach(self.openness, self.target, 2.0 * dt)
        self.transform.rotation = Quat { x: 0.0, y: self.openness * self.open_angle, z: 0.0, w: 1.0 }
    }

    @on(event) fn event(var self, e: Interacted) {
        if self.locked { return }
        self.target = if self.target == 0.0 { 1.0 } else { 0.0 }
    }
}
"#;

#[test]
fn door_opens_when_interacted_and_stays_shut_when_locked() {
    let mut app = app();
    load(&mut app, DOOR);
    let (open, locked) = {
        let w = app.world_mut();
        let a = w.spawn(Transform::default()).id();
        let b = w.spawn(Transform::default()).id();
        w.add_behaviour(a, "Door", Some("(open_angle: 100.0)"))
            .unwrap();
        w.add_behaviour(b, "Door", Some("(locked: true)")).unwrap();
        (a, b)
    };
    frames(&mut app, 2);
    assert_eq!(
        app.world().resource::<GoboRuntime>().state_of(open, "Door"),
        Some(State::Active)
    );
    // `requires Transform` found the Transform that was there; nothing moved yet
    assert_eq!(app.world().get::<Transform>(open).unwrap().rotation.y, 0.0);
    for e in [open, locked] {
        let by = Value::Struct(vec![("by".into(), Value::Int(e.to_bits() as i64))]);
        app.world_mut()
            .resource_mut::<GoboRuntime>()
            .send_event("Interacted", e, &by)
            .unwrap();
    }
    frames(&mut app, 60);
    let y = app.world().get::<Transform>(open).unwrap().rotation.y;
    assert!(
        (y - 100.0).abs() < 1e-3,
        "the door swung to its open angle: {y}"
    );
    assert_eq!(
        app.world().get::<Transform>(locked).unwrap().rotation.y,
        0.0
    );
    // the editor reads the state of an instance, vars included
    let v = app.world().behaviour_value(open, "Door").unwrap();
    assert_eq!(v.field("openness"), Some(&Value::Float(1.0)));
    assert_eq!(v.field("open_angle"), Some(&Value::Float(100.0)));
}
