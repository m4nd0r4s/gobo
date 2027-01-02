//! Events that cross between processes: what leaves, what stays, what is copied, and who caused it.
use bevy::prelude::*;
use bevy_gobo::*;
use gobo_core::schema::Value;

const SCRIPT: &str = r#"
use ecs::{Entity, @behaviour, @component, @event, @on}
@event struct Struck { by: Entity, mark: Entity?, damage: float }
@event struct Soaked { amount: float }
@event struct Hurt { damage: float }
@event struct Swing { at: Entity }
@event struct Bitten { by: Entity }
@component struct Life { left: float = 10.0, soaked: float = 0.0 }

@behaviour(requires: [Life])
struct Beast {}
impl Beast {
    @on(event) fn struck(var self, e: Struck) {
        self.life.left -= e.damage
        self.entity.trigger(Hurt { damage: e.damage })
    }
    @on(event) fn soaked(var self, e: Soaked) { self.life.soaked += e.amount }
}

@behaviour
struct Hero {}
impl Hero {
    @on(event) fn bitten(var self, e: Bitten) { self.entity.trigger(Swing { at: e.by }) }
    @on(event) fn swing(var self, e: Swing) {
        e.at.trigger(Struck { by: self.entity, mark: Some(e.at), damage: 3.0 })
        e.at.trigger(Soaked { amount: 1.0 })
    }
}
"#;

fn app(relay: EventRelay) -> (App, Entity, Entity) {
    let mut app = App::new();
    app.add_plugins(GoboPlugin).insert_resource(relay);
    let loaded = app.world_mut().gobo_load(SCRIPT);
    assert!(loaded.rejected.is_none(), "{:?}", loaded.rejected);
    let world = app.world_mut();
    let beast = world.spawn_empty().id();
    let hero = world.spawn_empty().id();
    world.insert_script_component(beast, "Life", "()").unwrap();
    world.add_behaviour(beast, "Beast", None).unwrap();
    world.add_behaviour(hero, "Hero", None).unwrap();
    app.update();
    (app, hero, beast)
}

fn swing(app: &mut App, hero: Entity, beast: Entity) {
    let at = Value::strukt(&[("at", Value::Int(beast.to_bits() as i64))]);
    app.world_mut()
        .resource_mut::<GoboRuntime>()
        .send_event("Swing", hero, &at)
        .unwrap();
    app.update();
}

fn life(app: &App, beast: Entity, field: &str) -> f64 {
    let life = app.world().script_component_value(beast, "Life").unwrap();
    life.field(field).and_then(Value::as_f64).unwrap()
}

#[test]
fn an_event_on_a_proxy_leaves_and_the_others_stay() {
    let (mut app, hero, beast) = app(EventRelay::new(Away::only(&["Struck"]), &[]));
    app.world_mut().entity_mut(beast).insert(Proxy);
    swing(&mut app, hero, beast);
    assert_eq!(life(&app, beast, "left"), 10.0);
    assert_eq!(life(&app, beast, "soaked"), 1.0);
    let out = app.world_mut().resource_mut::<EventRelay>().take();
    assert_eq!(out.len(), 1);
    assert_eq!((out[0].name.as_str(), out[0].target), ("Struck", beast));
    assert_eq!(out[0].cause, Some(hero));
    assert!(!out[0].copy);
    let named: Vec<u64> = out[0].entities.iter().map(|i| out[0].words[*i]).collect();
    assert_eq!(named, [hero.to_bits(), beast.to_bits()]);
}

#[test]
fn a_received_event_is_handled_and_copied_to_the_watchers() {
    let (mut app, hero, beast) = app(EventRelay::new(Away::All, &["Hurt"]));
    app.world_mut().entity_mut(beast).insert(Shared);
    let words = vec![hero.to_bits(), 0, 0, 4.0f64.to_bits()];
    let mut runtime = app.world_mut().resource_mut::<GoboRuntime>();
    runtime
        .receive_event("Struck", beast, Some(hero), words)
        .unwrap();
    assert!(
        runtime
            .receive_event("Struck", beast, None, vec![1])
            .is_err()
    );
    assert!(
        runtime
            .receive_event("Nothing", beast, None, vec![])
            .is_err()
    );
    app.update();
    assert_eq!(life(&app, beast, "left"), 6.0);
    let out = app.world_mut().resource_mut::<EventRelay>().take();
    assert_eq!(out.len(), 1);
    assert_eq!((out[0].name.as_str(), out[0].copy), ("Hurt", true));
    // the chain keeps who began it
    assert_eq!(out[0].cause, Some(hero));
}

#[test]
fn a_received_event_does_not_leave_again() {
    let (mut app, hero, beast) = app(EventRelay::new(Away::All, &[]));
    app.world_mut().entity_mut(beast).insert(Proxy);
    let words = vec![hero.to_bits(), 0, 0, 4.0f64.to_bits()];
    app.world_mut()
        .resource_mut::<GoboRuntime>()
        .receive_event("Struck", beast, Some(hero), words)
        .unwrap();
    app.update();
    assert_eq!(life(&app, beast, "left"), 6.0);
    // what its handler set off on the proxy does leave
    let out = app.world_mut().resource_mut::<EventRelay>().take();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].name, "Hurt");
}

#[test]
fn a_quiet_proxy_does_not_speak_for_the_real_one() {
    let (mut app, hero, beast) = app(EventRelay::new(Away::All, &[]).quiet());
    app.world_mut().entity_mut(beast).insert(Proxy);
    let words = vec![hero.to_bits(), 0, 0, 4.0f64.to_bits()];
    app.world_mut()
        .resource_mut::<GoboRuntime>()
        .receive_event("Struck", beast, Some(hero), words)
        .unwrap();
    app.update();
    assert!(
        app.world_mut()
            .resource_mut::<EventRelay>()
            .take()
            .is_empty()
    );
    // the hero's own blow still leaves
    swing(&mut app, hero, beast);
    assert_eq!(app.world_mut().resource_mut::<EventRelay>().take().len(), 2);
    // and so does what the hero does about a bite of the beast
    app.world_mut()
        .resource_mut::<GoboRuntime>()
        .receive_event("Bitten", hero, Some(beast), vec![beast.to_bits()])
        .unwrap();
    app.update();
    let out = app.world_mut().resource_mut::<EventRelay>().take();
    assert_eq!(out.len(), 2);
    assert_eq!(out[0].cause, Some(hero));
}

#[test]
fn numbers_are_read_and_written_by_name() {
    let (mut app, _hero, beast) = app(EventRelay::default());
    app.world_mut()
        .resource_scope(|world, scripts: Mut<GoboRuntime>| {
            let left = scripts.fact("Life", "left").unwrap();
            assert!(scripts.fact("Life", "nothing").is_none());
            let mut words = scripts.words(world, beast, "Life").unwrap();
            assert_eq!(left.get(&words), 10.0);
            left.set(&mut words, 7.5);
            assert!(scripts.set_words(world, beast, "Life", &words));
            assert!(!scripts.set_words(world, beast, "Life", &[]));
        });
    assert_eq!(life(&app, beast, "left"), 7.5);
    let mut packed = [0u64; 2];
    for (axis, value) in [1.5, -2.0, 3.25].into_iter().enumerate() {
        Fact::Axis(0, axis as u8).set(&mut packed, value);
    }
    assert_eq!(
        [0, 1, 2].map(|axis| Fact::Axis(0, axis).get(&packed)),
        [1.5, -2.0, 3.25]
    );
}

#[test]
fn a_quiet_proxy_says_what_only_it_knows() {
    let relay = EventRelay::new(Away::All, &[]).quiet().with_own(&["Hurt"]);
    let (mut app, hero, beast) = app(relay);
    app.world_mut().entity_mut(beast).insert(Proxy);
    let sent = |app: &mut App| -> Vec<String> {
        let out = app.world_mut().resource_mut::<EventRelay>().take();
        out.into_iter().map(|e| e.name).collect()
    };
    let amount = Value::strukt(&[("damage", Value::Float(1.0))]);
    let mut runtime = app.world_mut().resource_mut::<GoboRuntime>();
    runtime.send_event("Hurt", beast, &amount).unwrap();
    app.update();
    assert_eq!(sent(&mut app), ["Hurt"]);
    // but not as the echo of what came from the other side
    let words = vec![hero.to_bits(), 0, 0, 4.0f64.to_bits()];
    app.world_mut()
        .resource_mut::<GoboRuntime>()
        .receive_event("Struck", beast, Some(hero), words)
        .unwrap();
    app.update();
    assert!(sent(&mut app).is_empty());
}
