//! L4c: what scripts print and log in a Bevy app: captured records, the `tracing` events (target
//! `gobo`, the level of the call, the place as a field) and the level gate that follows `tracing`.
use bevy::log::tracing::{self, Subscriber};
use bevy::log::tracing_subscriber::{self, Layer, layer::Context, layer::SubscriberExt};
use bevy::prelude::*;
use bevy_gobo::*;
use std::sync::{Arc, Mutex};

const SRC: &str = "fn boom() -> string {\n    fail(\"built although filtered\")\n    \"never\"\n}\n@behaviour\nstruct Chatty {\n    var frames: int = 0\n}\n\nimpl Chatty {\n    @on(update) fn update(var self, dt: float) {\n        self.frames += 1\n        print(\"hello {self.frames}\")\n        log::info(\"frame {self.frames}\")\n        log::debug(\"debug {boom()}\")\n        log::error(\"bad\")\n    }\n}\nuse log\nuse ecs::{@behaviour, @on}\n";

fn app() -> App {
    let mut app = App::new();
    app.add_plugins(GoboPlugin);
    app.world_mut().resource_mut::<GoboRuntime>().dt_override = Some(1.0 / 60.0);
    app
}

fn spawn_chatty(app: &mut App) {
    let r = app.world_mut().gobo_load(SRC);
    assert!(r.rejected.is_none(), "{:?}", r.rejected);
    let e = app.world_mut().spawn_empty().id();
    app.world_mut().add_behaviour(e, "Chatty", None).unwrap();
}

#[test]
fn captured_records_carry_level_place_and_function() {
    let mut app = app();
    {
        let mut rt = app.world_mut().resource_mut::<GoboRuntime>();
        rt.capture_log(true);
        rt.forward_log_to_tracing(false);
        rt.set_script_name("chatty.gobo");
    }
    spawn_chatty(&mut app);
    app.update();
    app.update();
    let recs = app
        .world_mut()
        .resource_mut::<GoboRuntime>()
        .take_log_records();
    // `debug` calls `boom()`: it would trap if it were built, and capturing lets `info` through
    let shown: Vec<_> = recs
        .iter()
        .take(4)
        .map(|r| (r.level.name(), r.print, r.message.as_str(), r.line))
        .collect();
    assert_eq!(
        shown,
        vec![
            ("info", true, "hello 1", 13),
            ("info", false, "frame 1", 14),
            ("error", false, "bad", 16),
            ("info", true, "hello 2", 13),
        ]
    );
    assert_eq!(recs[1].file.as_ref(), "chatty.gobo");
    assert!(
        recs[1].function.starts_with("Chatty"),
        "{}",
        recs[1].function
    );
    assert!(app.world().resource::<GoboRuntime>().problems.is_empty());
}

type Events = Arc<Mutex<Vec<(String, String, String)>>>;

struct Collect(Events);

struct Fields(String, String);
impl tracing::field::Visit for Fields {
    fn record_debug(&mut self, f: &tracing::field::Field, v: &dyn std::fmt::Debug) {
        if f.name() == "message" {
            self.0 = format!("{v:?}");
        } else {
            self.1.push_str(&format!(" {}={v:?}", f.name()));
        }
    }
}

impl<S: Subscriber> Layer<S> for Collect {
    fn on_event(&self, ev: &tracing::Event<'_>, _: Context<'_, S>) {
        let mut f = Fields(String::new(), String::new());
        ev.record(&mut f);
        self.0.lock().unwrap().push((
            format!("{} {}", ev.metadata().level(), ev.metadata().target()),
            f.0,
            f.1,
        ));
    }
}

#[test]
fn scripts_log_through_tracing_with_target_gobo_and_follow_its_level() {
    let events: Events = Arc::default();
    let sub = tracing_subscriber::registry()
        .with(Collect(events.clone()))
        .with(tracing_subscriber::filter::LevelFilter::INFO);
    tracing::subscriber::with_default(sub, || {
        let mut app = app();
        app.world_mut()
            .resource_mut::<GoboRuntime>()
            .set_script_name("chatty.gobo");
        spawn_chatty(&mut app);
        // the subscriber wants `info`: `log::debug` is not built (`boom` would trap)
        app.update();
        assert!(app.world().resource::<GoboRuntime>().problems.is_empty());
    });
    let ev = events.lock().unwrap().clone();
    let gobo: Vec<_> = ev.iter().filter(|e| e.0.contains("gobo")).collect();
    assert_eq!(gobo.len(), 3, "{ev:?}");
    assert_eq!(gobo[0].0, "INFO gobo::print");
    assert_eq!(gobo[0].1, "hello 1");
    assert_eq!(gobo[1].0, "INFO gobo");
    assert_eq!(gobo[1].1, "frame 1");
    assert!(gobo[1].2.contains("script=chatty.gobo:14"), "{}", gobo[1].2);
    assert!(gobo[1].2.contains("function=Chatty"), "{}", gobo[1].2);
    assert_eq!(gobo[2].0, "ERROR gobo");
}

#[test]
fn an_explicit_level_overrides_tracing() {
    let events: Events = Arc::default();
    let sub = tracing_subscriber::registry().with(Collect(events.clone()));
    tracing::subscriber::with_default(sub, || {
        let mut app = app();
        app.world_mut()
            .resource_mut::<GoboRuntime>()
            .set_log_level(Some(gobo_core::log::LogLevel::Error));
        spawn_chatty(&mut app);
        app.update();
    });
    let ev = events.lock().unwrap().clone();
    // `print` is never filtered; of the levels only `error` gets through
    let gobo: Vec<_> = ev
        .iter()
        .filter(|e| e.0.contains("gobo"))
        .map(|e| e.0.as_str())
        .collect();
    assert_eq!(gobo, ["INFO gobo::print", "ERROR gobo"], "{ev:?}");
}
