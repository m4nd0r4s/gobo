//! L4b: Gobo tests that run inside a headless Bevy app, as the proposal shows them: spawn the
//! world, trigger something, `wait` in simulated time (frame stepping at a fixed dt), assert on
//! components. Each test gets a fresh app; a failing assert is a failed test with its line.
use bevy::prelude::*;
use bevy_gobo::testing::WorldTests;
use bevy_gobo::*;

const SCRIPT: &str = r#"use bevy::Transform
use math
use ecs::{@event, @behaviour, @on}
use time::wait
use ecs::Entity
use math::Quat
use editor::{@range, @test}
@event struct Interacted { by: Entity }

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

@test coro fn the_door_opens_after_a_second() {
    let door = entity::named("door")
    door.trigger(Interacted { by: door })
    wait(1.0)
    if let Some(t) = door.get<Transform>() {
        assert(t.rotation.y > 80.0, "the door should be open after a second")
    } else {
        fail("the door has no Transform")
    }
}

@test coro fn the_locked_door_stays_shut() {
    let door = entity::named("locked_door")
    door.trigger(Interacted { by: door })
    wait(1.0)
    if let Some(t) = door.get<Transform>() {
        assert(t.rotation.y == 0.0, "a locked door does not move")
    }
}

@test coro fn a_failing_test_says_where() {
    wait(0.25)
    assert(1 + 1 == 3, "arithmetic")
}

@test("a plain test is not a world test") fn a_plain_test_is_not_a_world_test() { assert(true) }
"#;

fn suite() -> WorldTests {
    WorldTests::new(SCRIPT).populate(|app| {
        let w = app.world_mut();
        let a = w.spawn((Transform::default(), Name::new("door"))).id();
        w.add_behaviour(a, "Door", None).unwrap();
        let b = w
            .spawn((Transform::default(), Name::new("locked_door")))
            .id();
        w.add_behaviour(b, "Door", Some("(locked: true)")).unwrap();
    })
}

#[test]
fn world_tests_run_in_simulated_time_and_assert_on_components() {
    let results = suite().run(None).unwrap();
    let by = |n: &str| {
        results
            .iter()
            .find(|r| r.name == n)
            .unwrap_or_else(|| panic!("no {n}: {results:?}"))
    };
    let open = by("the_door_opens_after_a_second");
    assert!(open.passed, "{open:?}");
    // one simulated second of frames at 1/64 s, plus the frames the door needs to start
    assert!((64..=70).contains(&open.frames), "{open:?}");
    assert!(by("the_locked_door_stays_shut").passed);
    let bad = by("a_failing_test_says_where");
    assert!(!bad.passed);
    assert_eq!(bad.message.as_deref(), Some("arithmetic"));
    assert_eq!(bad.location.map(|l| l.0), Some(52), "{bad:?}");
    // the plain `test` block is `gobo test`'s, not the app's
    assert_eq!(results.len(), 3, "{results:?}");
}

#[test]
fn the_filter_and_the_listing() {
    let s = suite();
    let all = s.list(None).unwrap();
    assert_eq!(all.len(), 3, "{all:?}");
    let one = s.run(Some("locked")).unwrap();
    assert_eq!(one.len(), 1);
    assert!(one[0].passed);
}

#[test]
fn a_script_that_does_not_load_is_an_error_not_a_pass() {
    let e = WorldTests::new("fn f( {").run(None).unwrap_err();
    assert!(!e.is_empty());
}
